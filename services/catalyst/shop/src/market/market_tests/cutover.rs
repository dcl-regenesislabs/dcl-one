//! The catalogue while the collections index takes a network from the
//! mirror, and after the configuration stops asking it to: a network this
//! process will project that the index has not published yet, a network the
//! database still gives the index after the configuration drops it, and
//! replicas whose `MARKETPLACE_COLLECTIONS_INDEX_OWNS` differs from the
//! writer's.

use super::super::catalogue::owning;
use super::super::chain_walk::ChainNet;
use super::*;

/// `settings` on a process that projects `owned`, as the mainnet posture's
/// `MARKETPLACE_COLLECTIONS_INDEX_OWNS` sets it.
fn taking(mut settings: Settings, owned: &[ChainNet]) -> Settings {
    settings.market.indexes.collections_enabled = true;
    settings.market.indexes.collections_owned = owned.to_vec();
    settings
}

/// A process with `settings` over `pool`.
fn node(pool: &PgPool, settings: Settings) -> SharedState {
    let state = Arc::new(super::super::MarketplaceState::new(
        pool.clone(),
        crate::http::Outbound::for_tests(),
        settings,
    ));
    state.test_allow_loopback.store(true, Ordering::Relaxed);
    state
}

/// `mirror`'s complete pass of `network`, `age_secs` old, proven on `chain`
/// (`None`: a legacy pass that names no chain). An items pass on a testnet
/// chain marks its rows, as the mirror's own testnet passes do.
async fn set_pass(pool: &PgPool, mirror: &str, network: &str, chain: Option<i64>, age_secs: i64) {
    sqlx::query(
        "INSERT INTO shop.mirror_state (mirror, network, source_url, last_complete_pass_at, chain_id, marks_item_rows) \
         VALUES ($1, $2, 'test', timezone('UTC', now()) - make_interval(secs => $4::float8), $3, \
                 $1 = 'items' AND COALESCE($3 IN (11155111, 80002), false)) \
         ON CONFLICT (mirror, network) DO UPDATE SET last_complete_pass_at = EXCLUDED.last_complete_pass_at, \
             chain_id = EXCLUDED.chain_id, marks_item_rows = EXCLUDED.marks_item_rows",
    )
    .bind(mirror)
    .bind(network)
    .bind(chain)
    .bind(age_secs)
    .execute(pool)
    .await
    .unwrap();
}

/// The source and message of an answer that must be a 503.
fn refusal(code: StatusCode, body: &Value) -> (String, String) {
    assert_eq!(code, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    (
        body["source"].as_str().unwrap_or_default().to_string(),
        body["message"].as_str().unwrap_or_default().to_string(),
    )
}

/// The collections gate of the catalog, bid and owner reads
/// (`require_collections_on`) on a network this process will project but
/// the index has not published. Only a collections pass proven on the
/// network's chain serves. Each missing proof names the index and says what
/// is missing, a legacy pass that names no chain included. A process that
/// does not take the network reads the same legacy pass by the mirror's
/// rule. Once the index publishes, its rule decides and no mirror copy is
/// dated.
#[tokio::test]
async fn the_collections_gate_needs_a_chain_bound_pass_until_the_first_publication() {
    use super::super::catalogue::require_collections_on;
    use super::super::owned_items::ReadError;
    let Some(own) = super::super::tests::support::OwnDb::create("cutover-gate").await else {
        return;
    };
    let pool = own.pool.clone();
    let unused = "http://127.0.0.1:9";
    let polygon_taken = node(
        &pool,
        taking(market_settings(unused, unused, false), &[ChainNet::Matic]),
    );
    let mirror_rule = node(&pool, market_settings(unused, unused, false));
    let gate = |state: SharedState| {
        let pool = pool.clone();
        async move {
            let mut tx = pool.begin().await.unwrap();
            require_collections_on(&mut tx, &state, ChainNet::Matic, chrono::Utc::now()).await
        }
    };
    let refused = |result: Result<Option<chrono::NaiveDateTime>, ReadError>| match result {
        Err(ReadError::NotReady(source, why)) => (source.name(), why),
        other => panic!("refused: {other:?}"),
    };

    let (source, why) = refused(gate(polygon_taken.clone()).await);
    assert_eq!(source, "collections-index");
    assert!(why.contains("has no complete pass"), "{why}");
    for (chain, named) in [
        (None, "a legacy pass that names no chain"),
        (Some(80_002), "a pass read from chain 80002"),
    ] {
        set_pass(&pool, "collections", "matic", chain, 0).await;
        let (source, why) = refused(gate(polygon_taken.clone()).await);
        assert_eq!(source, "collections-index", "{chain:?}");
        assert!(why.contains(named), "{why}");
        assert!(why.contains("on chain 137"), "{why}");
    }
    set_pass(&pool, "collections", "matic", None, 0).await;
    assert!(
        matches!(gate(mirror_rule.clone()).await, Ok(Some(_))),
        "the mirror's rule takes a legacy pass"
    );

    set_pass(&pool, "collections", "matic", Some(137), 0).await;
    assert!(matches!(gate(polygon_taken.clone()).await, Ok(Some(_))));
    owning::own(&pool, "matic", 137, 100, 0).await;
    assert!(
        matches!(gate(polygon_taken.clone()).await, Ok(None)),
        "a published network answers by the index's rule"
    );
    own.drop().await;
}

/// The bid book reads the same gate: during a takeover, a legacy collections
/// pass refuses Polygon's bids with `collections-index`, while a process that
/// does not take Polygon serves them from that pass. A pass proven on chain
/// 137 serves both.
#[tokio::test]
async fn polygon_bids_wait_for_a_chain_bound_collections_pass_during_a_takeover() {
    let url = serve_empty_graph().await;
    let Some((state, own)) = state_with_the_bid_book(&url).await else {
        return;
    };
    let pool = own.pool.clone();
    super::super::trade_events::tests::publish_cursors(&pool).await;
    for indexer in ["sales", "nft"] {
        sqlx::query(
            "INSERT INTO shop.chain_cursor (indexer, network, start_block, last_block, last_block_hash, fold_through, folded_block, folded_at, full_history, chain_id) \
             VALUES ($1, 'matic', 1, 100, '0x' || repeat('0', 64), 100, 100, timezone('UTC', now()), true, 137) \
             ON CONFLICT (indexer, network) DO UPDATE SET last_block = 100, fold_through = 100, folded_block = 100, \
                 folded_at = EXCLUDED.folded_at, full_history = true, chain_id = 137",
        )
        .bind(indexer)
        .execute(&pool)
        .await
        .unwrap();
    }
    let polygon_taken = node(&pool, taking(state.settings.clone(), &[ChainNet::Matic]));
    let bids = "/v1/bids?network=MATIC";
    for reader in [&state, &polygon_taken] {
        let (code, body) = get(market_router(reader.clone()), bids).await;
        assert_eq!(code, StatusCode::OK, "{body}");
    }

    set_pass(&pool, "collections", "matic", None, 0).await;
    let (code, body) = get(market_router(polygon_taken.clone()), bids).await;
    let (source, why) = refusal(code, &body);
    assert_eq!(source, "collections-index");
    assert!(why.contains("a legacy pass that names no chain"), "{why}");
    let (code, body) = get(market_router(state.clone()), bids).await;
    assert_eq!(code, StatusCode::OK, "the mirror's rule: {body}");
    own.drop().await;
}

/// A walking node's catalogue: one approved Polygon item with a v3 mint
/// offer, both mirrors' passes proven on their chains, and the nft and
/// trade-events indexes published.
async fn polygon_catalog(
    url: &str,
) -> Option<(SharedState, super::super::tests::support::OwnDb, String)> {
    let (state, own) = state_over_own(url, true).await?;
    let pool = &own.pool;
    let contract = contract_of(&tag(), 1);
    seed_item_row(pool, &contract, "1", CREATOR).await;
    sqlx::query(
        "UPDATE shop.items SET search_is_collection_approved = true, first_listed_at = 1 \
         WHERE contract_address = $1",
    )
    .bind(&contract)
    .execute(pool)
    .await
    .unwrap();
    mirror_passes(pool, "matic", Some(137)).await;
    mirror_passes(pool, "ethereum", Some(1)).await;
    super::super::owned_items::test_support::publish(pool, &ChainNet::ALL, false, Duration::ZERO)
        .await;
    super::super::trade_events::tests::publish_cursors(pool).await;
    insert_trade(
        pool,
        "public_item_order",
        CREATOR,
        Asset {
            asset_type: 4,
            contract: contract.clone(),
            value: "1".into(),
        },
        Asset {
            asset_type: 1,
            contract: listings::mana_token(137).unwrap().into(),
            value: "500000000000000000".into(),
        },
    )
    .await;
    Some((state, own, contract))
}

/// The catalog's mint offers need the collections copy of their network
/// (`require_collections_on`). On a page that needs no listing, a network
/// whose copy is not proven during a takeover is left out of the mint leg,
/// and the item is still listed without its offer. A page that filters on
/// mints or listings refuses with `collections-index` instead. A process
/// that does not take Polygon serves the offer from the same legacy pass.
#[tokio::test]
async fn a_catalog_page_drops_only_the_mint_leg_of_a_network_awaiting_its_publication() {
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let Some((state, own, contract)) = polygon_catalog(&url).await else {
        return;
    };
    let pool = own.pool.clone();
    let polygon_taken = node(&pool, taking(state.settings.clone(), &[ChainNet::Matic]));
    let page = format!("/v2/catalog?network=MATIC&id={contract}-1");
    let offer = |body: &Value| body["data"][0]["tradeId"].as_str().map(str::to_string);
    for reader in [&state, &polygon_taken] {
        let (code, body) = get(market_router(reader.clone()), &page).await;
        assert_eq!(code, StatusCode::OK, "{body}");
        assert!(
            offer(&body).is_some(),
            "the proven copy serves the offer: {body}"
        );
    }

    set_pass(&pool, "collections", "matic", None, 0).await;
    let (code, body) = get(market_router(polygon_taken.clone()), &page).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(body["total"], 1, "{body}");
    assert_eq!(offer(&body), None, "only the mint leg is dropped: {body}");
    for filter in ["onlyMinting=true", "onlyListing=true"] {
        let (code, body) = get(
            market_router(polygon_taken.clone()),
            &format!("{page}&{filter}"),
        )
        .await;
        let (source, why) = refusal(code, &body);
        assert_eq!(source, "collections-index", "{filter}");
        assert!(
            why.contains("a legacy pass that names no chain"),
            "{filter}: {why}"
        );
    }
    let (code, body) = get(market_router(state.clone()), &page).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert!(offer(&body).is_some(), "the mirror's rule: {body}");
    own.drop().await;
}

/// A priced read during a takeover whose items pass is proven but past its
/// money budget names the items mirror and its switch, as the mirror's own
/// rule does, not the collections index that is already on. A descriptive
/// read still answers from the same passes.
#[tokio::test]
async fn a_stale_items_pass_during_a_takeover_names_the_items_mirror() {
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let Some((state, own, _)) = polygon_catalog(&url).await else {
        return;
    };
    let pool = own.pool.clone();
    let polygon_taken = node(&pool, taking(state.settings.clone(), &[ChainNet::Matic]));
    let budget = i64::try_from(mirrors::price_max_age(&state.settings).as_secs()).unwrap();
    set_pass(&pool, "items", "matic", Some(137), budget + 120).await;
    for uri in ["/v1/catalog?network=MATIC", "/v2/catalog?network=MATIC"] {
        for (reader, name) in [(&polygon_taken, "taking polygon"), (&state, "mirror rule")] {
            let (code, body) = get(market_router(reader.clone()), uri).await;
            let (source, why) = refusal(code, &body);
            assert_eq!(
                (source.as_str(), body["configure"].as_str()),
                ("items-mirror", Some("MARKETPLACE_MIRRORS_ENABLED")),
                "{name} {uri}: {body}"
            );
            assert!(why.contains("freshness budget"), "{name} {uri}: {why}");
        }
    }
    let (code, body) = get(
        market_router(polygon_taken.clone()),
        "/v1/collections?network=MATIC",
    )
    .await;
    assert_eq!(code, StatusCode::OK, "{body}");
    own.drop().await;
}

/// A network the database gives the index stays the index's when this
/// process's configuration stops projecting it: `OWNS` without it (the
/// posture leaves a network with a start or stop block out of its default
/// the same way), `OWNS` empty, or the index off. Reads keep the index's
/// rule: a descriptive read serves the last publication however old, and a
/// priced one refuses with `collections-index` once it is stale. The
/// lambdas answer from the catalogue without asking the graph, and the
/// mirror never walks the network. Only a hand-back returns it to the
/// mirror.
#[tokio::test]
async fn a_network_the_config_no_longer_projects_stays_the_indexs_until_a_hand_back() {
    let up = FakeGraph::new();
    let Some((pool, state, polygon)) = owned_polygon_market(&up).await else {
        return;
    };
    owning::own(&pool, "ethereum", 1, 100, 0).await;
    let stale = super::super::chain_walk::READY_WINDOW.num_seconds() + 600;
    owning::own(&pool, "matic", 137, 100, stale).await;
    let mut index_off = taking(state.settings.clone(), &ChainNet::ALL);
    index_off.market.indexes.collections_enabled = false;
    let jobs = crate::jobs::Jobs::new();
    let ctx = job_ctx(&jobs).await;
    for (config, settings) in [
        (
            "OWNS=ethereum",
            taking(state.settings.clone(), &[ChainNet::Ethereum]),
        ),
        ("OWNS=", taking(state.settings.clone(), &[])),
        ("index off", index_off),
    ] {
        let reader = node(&pool, settings);
        let (code, body) = get(
            market_router(reader.clone()),
            "/v1/collections?network=MATIC",
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{config}: {body}");
        assert_eq!(
            collection_contracts(&body),
            std::slice::from_ref(&polygon),
            "{config}"
        );
        let (code, body) = get(market_router(reader.clone()), "/v1/catalog?network=MATIC").await;
        let (source, _) = refusal(code, &body);
        assert_eq!(source, "collections-index", "{config}: {body}");
        let (code, body) = get(
            super::super::router(reader.clone()),
            "/lambdas/collections/wearables?textSearch=item",
        )
        .await;
        assert_eq!(code, StatusCode::OK, "{config}: {body}");
        for mirror in [mirrors::Mirror::Collections, mirrors::Mirror::Items] {
            mirrors::run_tick(&reader, mirror, &ctx).await.unwrap();
        }
        assert!(
            up.requests.lock().unwrap().is_empty(),
            "{config}: neither the lambdas nor the mirrors read a subgraph"
        );
    }

    assert!(
        super::super::collections_projection::hand_back(&pool, ChainNet::Matic)
            .await
            .unwrap()
    );
    let reader = node(&pool, taking(state.settings.clone(), &[ChainNet::Ethereum]));
    let (code, body) = get(
        market_router(reader.clone()),
        "/v1/collections?network=MATIC",
    )
    .await;
    let (source, _) = refusal(code, &body);
    assert_eq!(source, "collections-mirror", "{body}");
    mirrors::run_tick(&reader, mirrors::Mirror::Collections, &ctx)
        .await
        .unwrap();
    assert!(
        !up.requests.lock().unwrap().is_empty(),
        "the mirror walks the handed-back network"
    );
    drop(reader);
    drop(state);
    pool.close().await;
}

/// An account inventory names its items from the catalogue, so while
/// Polygon awaits its first publication it takes the catalogue's takeover
/// rule. Only an items pass proven on chain 137 serves. No pass, a legacy
/// pass that names no chain, or another chain's pass each refuse with
/// `collections-index` and name the case. A process that does not take
/// Polygon still serves the legacy pass by the mirror's mainnet rule. Once
/// the index publishes, its rule decides.
#[tokio::test]
async fn an_account_inventory_needs_a_chain_bound_items_pass_while_its_network_awaits_publication()
{
    let up = FakeGraph::new();
    let url = serve_graph(up.clone()).await;
    let Some((state, own)) = state_over_own(&url, true).await else {
        return;
    };
    let pool = own.pool.clone();
    let c = contract_of(&tag(), 9);
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        "INSERT INTO shop.items (network, contract_address, item_id, chain_id, item_type, urn, creator, rarity, total_supply, max_supply, available, price, image, name, category, body_shapes, search_is_collection_approved, created_at, updated_at, reviewed_at, mirrored_at) \
         VALUES ('matic', '{c}', 0, 137, 'wearable_v2', 'urn:decentraland:matic:collections-v2:{c}:0', '{WALLET_B}', 'rare', 1, 9, 1, 5, 'i', 'Hat', 'hat', ARRAY['BaseMale'], true, 1, 1, 1, now()); \
         INSERT INTO shop.nft (network, contract_address, token_id, owner, item_id, issued_id, minted_block, minted_at, transferred_block, transferred_log, transferred_at) \
         VALUES ('matic', '{c}', 1, '{WALLET_A}', 0, 1, 1, 1, 1, 0, 1)"
    )))
    .execute(&pool)
    .await
    .unwrap();
    super::super::owned_items::test_support::publish(&pool, &ChainNet::ALL, false, Duration::ZERO)
        .await;
    set_pass(&pool, "items", "ethereum", Some(1), 0).await;
    let polygon_taken = node(&pool, taking(state.settings.clone(), &[ChainNet::Matic]));
    let inventory = format!("/lambdas/users/{WALLET_A}/wearables");
    let names = |body: &Value| -> Vec<String> {
        body["elements"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["name"].as_str().unwrap().to_string())
            .collect()
    };
    let (code, body) = get(super::super::router(polygon_taken.clone()), &inventory).await;
    let (source, why) = refusal(code, &body);
    assert_eq!(source, "collections-index", "{body}");
    assert!(
        why.contains("the items mirror has no complete pass"),
        "{why}"
    );
    for (chain, named) in [
        (None, "a legacy pass that names no chain"),
        (Some(80_002), "a pass read from chain 80002"),
    ] {
        set_pass(&pool, "items", "matic", chain, 0).await;
        let (code, body) = get(super::super::router(polygon_taken.clone()), &inventory).await;
        let (source, why) = refusal(code, &body);
        assert_eq!(source, "collections-index", "{chain:?}: {body}");
        assert!(why.contains(named), "{why}");
    }
    set_pass(&pool, "items", "matic", None, 0).await;
    let (code, body) = get(super::super::router(state.clone()), &inventory).await;
    assert_eq!(code, StatusCode::OK, "the mirror's rule: {body}");
    assert_eq!(names(&body), ["Hat"]);
    set_pass(&pool, "items", "matic", Some(137), 0).await;
    let (code, body) = get(super::super::router(polygon_taken.clone()), &inventory).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert_eq!(names(&body), ["Hat"]);
    owning::own(&pool, "matic", 137, 100, 0).await;
    sqlx::query("DELETE FROM shop.mirror_state WHERE network = 'matic'")
        .execute(&pool)
        .await
        .unwrap();
    let (code, body) = get(super::super::router(polygon_taken.clone()), &inventory).await;
    assert_eq!(code, StatusCode::OK, "published: {body}");
    assert_eq!(names(&body), ["Hat"]);
    own.drop().await;
}

/// A replica decides that a network awaits its first publication from its
/// own `MARKETPLACE_COLLECTIONS_INDEX_OWNS`, not the writer's. Here the
/// writer hands nothing to the index (`OWNS=`). A replica left on the
/// default list fails closed: its catalogue reads need chain-bound passes,
/// and the lambdas never fall back to the subgraphs. A replica on the
/// writer's list reads the same rows by the mirror's rule and falls back.
#[tokio::test]
async fn a_replica_whose_ownership_differs_from_the_writers_fails_closed() {
    let (matic, eth) = (FakeGraph::new(), FakeGraph::new());
    let (matic_url, eth_url) = (
        serve_graph(matic.clone()).await,
        serve_graph(eth.clone()).await,
    );
    let Some(own) = super::super::tests::support::OwnDb::create("cutover-replicas").await else {
        return;
    };
    let pool = own.pool.clone();
    let base = market_settings(&matic_url, &eth_url, false);
    let default_list = node(&pool, taking(base.clone(), &ChainNet::ALL));
    let writers_list = node(&pool, taking(base, &[]));
    for network in ["matic", "ethereum"] {
        mirror_passes(&pool, network, None).await;
    }
    let (code, body) = get(market_router(default_list.clone()), "/v1/collections").await;
    let (source, why) = refusal(code, &body);
    assert_eq!(source, "collections-index", "{body}");
    assert!(why.contains("a legacy pass that names no chain"), "{why}");
    let (code, body) = get(market_router(writers_list.clone()), "/v1/collections").await;
    assert_eq!(code, StatusCode::OK, "{body}");

    // No pass yet: only the replica on the writer's list asks the graph.
    sqlx::query("DELETE FROM shop.mirror_state")
        .execute(&pool)
        .await
        .unwrap();
    let asked = || matic.requests.lock().unwrap().len() + eth.requests.lock().unwrap().len();
    let wearables = "/lambdas/collections/wearables?textSearch=hat";
    let (code, body) = get(super::super::router(default_list.clone()), wearables).await;
    let (source, _) = refusal(code, &body);
    assert_eq!(source, "collections-index", "{body}");
    assert_eq!(
        asked(),
        0,
        "no graph read while a network awaits publication"
    );
    let (code, body) = get(super::super::router(writers_list.clone()), wearables).await;
    assert_eq!(code, StatusCode::OK, "{body}");
    assert!(asked() > 0, "the graph answered for the refusing mirrors");
    own.drop().await;
}
